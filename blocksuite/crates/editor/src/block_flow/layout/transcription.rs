//! Page layout of `affine:transcription`, after AFFiNE `0.27.5`
//! `LitTranscriptionBlock` (`ai-transcription-block.ts`) and `attachment-viewer/audio/`.
//!
//! The block draws nothing of its own: it is a column of its children with a 4 px gap, and
//! it shows nothing at all while it has no children. The column is a flex container, so the
//! margins of the children stay inside it and do not collapse with each other.

use blocksuite_playground_doc::read::{BlockNode, TextAlign as BlockAlign};

use super::{FlowEnvironment, FlowPass};

/// Gap above the column (`audio-block.css.ts` root `gap: 12`).
pub(in crate::block_flow) const TRANSCRIPTION_GAP_ABOVE: f32 = 12.0;
/// Gap between the children (`ai-transcription-block.ts` `gap: 4px`).
pub(in crate::block_flow) const TRANSCRIPTION_CHILD_GAP: f32 = 4.0;

impl FlowPass<'_> {
    pub(super) fn flow_transcription(
        &mut self,
        children: &[BlockNode],
        x: f32,
        max_right: f32,
        list_depth: usize,
        align: BlockAlign,
        env: FlowEnvironment,
    ) {
        let mut shown = children.iter().filter(|child| !child.is_edgeless_only());
        let Some(first) = shown.next() else {
            return;
        };
        self.y += self
            .pending_margin
            .map_or(TRANSCRIPTION_GAP_ABOVE, |m| m.max(TRANSCRIPTION_GAP_ABOVE));
        for (idx, child) in std::iter::once(first).chain(shown).enumerate() {
            if idx > 0 {
                self.y += TRANSCRIPTION_CHILD_GAP;
            }
            self.pending_margin = None;
            self.flow(
                std::slice::from_ref(child),
                x,
                max_right,
                list_depth,
                align,
                env,
            );
            self.y += self.pending_margin.take().unwrap_or(0.0);
        }
        self.pending_margin = Some(0.0);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::{
        read::PageSnapshot, schema::BlockSpec, session::PageDocSession,
    };
    use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions};
    use y_octo::{Any, SessionValue, TextDeltaOp, TextInsert};

    use super::*;
    use crate::block_flow::{
        BlockFlow, FlowInput, FlowKind, FlowLayout, FormFactor, rich_blocks::CALLOUT_MARGIN_Y,
    };

    /// One state of the test page.
    #[derive(Clone, Copy)]
    struct Page<'a> {
        collapsed: bool,
        segment: &'a str,
        embed: bool,
        mime_type: &'a str,
        /// Whether the second transcription has a callout.
        fill_empty: bool,
    }

    const BASE: Page<'static> = Page {
        collapsed: true,
        segment: "00:00:01 Speaker 1: hi",
        embed: true,
        mime_type: "audio/opus",
        fill_empty: false,
    };

    /// Page → note → audio attachment → transcription → two callouts (a `Transcript` heading
    /// with a segment, and a `Summary`), then an attachment with a second transcription and a
    /// closing paragraph, as AFFiNE `0.27.5` writes them.
    fn snapshot(state: Page<'_>) -> PageSnapshot {
        let mut page = PageDocSession::new("doc:transcription-layout", 41).unwrap();
        let attachment = |caption: &str| BlockSpec::Attachment {
            name: "System Audio.opus".into(),
            size: 93_286,
            mime_type: state.mime_type.into(),
            source_id: "blob-audio".into(),
            caption: caption.into(),
            embed: state.embed,
        };
        let callout = |icon: &str| BlockSpec::Callout {
            icon: icon.into(),
            background_color: None,
        };
        let paragraph = |kind: &str, text: &str, collapsed: bool| {
            vec![
                (
                    "prop:type".into(),
                    SessionValue::Any(Any::String(kind.into())),
                ),
                (
                    "prop:text".into(),
                    SessionValue::Text(vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text(text.into()),
                        format: None,
                    }]),
                ),
                (
                    "prop:collapsed".into(),
                    SessionValue::Any(if collapsed { Any::True } else { Any::False }),
                ),
            ]
        };
        let mut blocks: Vec<(&str, &str, Option<BlockSpec>, Vec<(String, SessionValue)>)> = vec![
            (
                "page",
                "",
                Some(BlockSpec::Page {
                    title: "Recording".into(),
                }),
                vec![],
            ),
            ("note", "page", Some(BlockSpec::Note { xywh: None }), vec![]),
            (
                "audio",
                "note",
                Some(attachment("Japanese Song Snippet")),
                vec![],
            ),
            ("tr", "audio", None, vec![]),
            ("transcript", "tr", Some(callout("💬")), vec![]),
            (
                "t-title",
                "transcript",
                None,
                paragraph("h6", "Transcript", state.collapsed),
            ),
            (
                "seg",
                "transcript",
                None,
                paragraph("text", state.segment, false),
            ),
            ("summary", "tr", Some(callout("📑")), vec![]),
            (
                "s-title",
                "summary",
                None,
                paragraph("h6", "Summary", false),
            ),
            (
                "s-text",
                "summary",
                None,
                paragraph("text", "A short song.", false),
            ),
            ("audio-2", "note", Some(attachment("")), vec![]),
            ("tr-2", "audio-2", None, vec![]),
        ];
        if state.fill_empty {
            blocks.push(("late", "tr-2", Some(callout("💬")), vec![]));
            blocks.push(("late-text", "late", None, paragraph("text", "Late", false)));
        }
        blocks.push(("after", "note", None, paragraph("text", "After", false)));
        for (now, (id, parent, spec, props)) in (1..).zip(blocks) {
            let parent = (!parent.is_empty()).then_some(parent);
            match spec {
                Some(spec) => page.add_block(id, spec, parent, None, now).map(drop),
                None => {
                    let flavour = match id {
                        "tr" | "tr-2" => "affine:transcription",
                        _ => "affine:paragraph",
                    };
                    page.add_raw_block(id, flavour, 1, props, parent, None, now)
                        .map(drop)
                }
            }
            .unwrap();
        }
        page.read_page_snapshot().unwrap()
    }

    /// Lay out `pages` one after another with one `BlockFlow`, so each pass reuses the bodies
    /// of the pass before it.
    fn layout_in_turn(pages: &[PageSnapshot], expand: &[&str]) -> Vec<FlowLayout> {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let (titles, images) = (BTreeMap::new(), HashMap::new());
        let mut flow = BlockFlow::new();
        flow.local_expanded
            .extend(expand.iter().map(|id| id.to_string()));
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                pages
                    .iter()
                    .map(|snapshot| {
                        let input = FlowInput {
                            typography: Default::default(),
                            snapshot,
                            width: 600.0,
                            theme: crate::theme::PlaygroundTheme::Light,
                            page_titles: &titles,
                            images: &images,
                            pdf_previews: None,
                            doc_directory: None,
                            equation_draft: None,
                            env_rev: 0,
                            direction: Direction::Ltr,
                            locale: ui_i18n::Locale::En,
                            form_factor: FormFactor::Desktop,
                            default_code_line_numbers: None,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                        };
                        flow.layout(&input, window)
                    })
                    .collect()
            })
            .expect("layout")
        })
    }

    fn coords(layout: &FlowLayout) -> Vec<(String, f32, f32, String)> {
        let row =
            |b: &crate::block_flow::FlowBlock| (b.block_id.clone(), b.x, b.y, b.body.plain.clone());
        layout.blocks.iter().map(row).collect()
    }

    #[test]
    fn transcription_lays_out_children_as_a_gapped_column_inside_the_attachment() {
        let expanded = Page {
            collapsed: false,
            ..BASE
        };
        let pages = [snapshot(BASE), snapshot(expanded), snapshot(BASE)];
        let layouts = layout_in_turn(&pages, &[]);
        let local = layout_in_turn(&[snapshot(BASE)], &["t-title"]);
        let (collapsed, expanded, local) = (&layouts[0], &layouts[1], &local[0]);

        for layout in [collapsed, expanded, local] {
            assert!(
                layout
                    .blocks
                    .iter()
                    .all(|b| b.body.kind != FlowKind::Unknown)
            );
            for id in ["tr", "tr-2"] {
                assert!(layout.block(id).is_none(), "{id} draws a box of its own");
            }
            let audio = layout.block("audio").unwrap();
            let transcript = layout.block("transcript").unwrap();
            let summary = layout.block("summary").unwrap();
            assert_eq!(transcript.body.kind, FlowKind::Callout);
            assert_eq!((transcript.x, summary.x), (audio.x, audio.x));
            // The column sits inside the attachment, so the bottom margin of the attachment
            // comes after the column.
            assert_eq!(
                transcript.y,
                audio.rect().bottom() + TRANSCRIPTION_GAP_ABOVE + transcript.body.margin_top
            );
            assert_eq!(
                summary.y,
                transcript.rect().bottom()
                    + CALLOUT_MARGIN_Y
                    + TRANSCRIPTION_CHILD_GAP
                    + summary.body.margin_top
            );
            assert!(layout.block("s-text").is_some());
            let (audio_2, after) = (
                layout.block("audio-2").unwrap(),
                layout.block("after").unwrap(),
            );
            assert_eq!(
                audio_2.y,
                summary.rect().bottom()
                    + CALLOUT_MARGIN_Y
                    + audio.body.margin_bottom.max(audio_2.body.margin_top)
            );
            // A transcription without children adds no space.
            assert_eq!(
                after.y,
                audio_2.rect().bottom() + audio_2.body.margin_bottom.max(after.body.margin_top)
            );
        }
        // The collapsed `Transcript` heading hides its segment. A CRDT expand and a local
        // expand both show it.
        assert!(collapsed.block("seg").is_none());
        assert!(expanded.block("seg").is_some());
        assert!(local.block("seg").is_some());
        // A pass back to the first page gives the first layout again.
        assert_eq!(coords(collapsed), coords(&layouts[2]));
    }

    #[test]
    fn transcription_column_follows_child_edits_with_one_block_flow() {
        let expanded = Page {
            collapsed: false,
            ..BASE
        };
        let edited = Page {
            segment: "00:00:01 Speaker 1: a longer line of the transcript",
            ..expanded
        };
        let filled = Page {
            fill_empty: true,
            ..edited
        };
        let pages = [expanded, edited, filled, expanded].map(snapshot);
        let layouts = layout_in_turn(&pages, &[]);
        let fresh = layout_in_turn(&pages[1..3], &[]);
        let seg = |layout: &FlowLayout| layout.block("seg").unwrap().body.plain.clone();
        assert_eq!(seg(&layouts[1]), edited.segment);
        // A warm pass lays out the same page as a cold one.
        assert_eq!(coords(&layouts[1]), coords(&fresh[0]));
        assert_eq!(coords(&layouts[2]), coords(&fresh[1]));
        // The transcription that gets a child shows it in a column below its attachment.
        let audio_2 = layouts[2].block("audio-2").unwrap();
        let late = layouts[2].block("late").unwrap();
        assert_eq!(late.x, audio_2.x);
        assert_eq!(
            late.y,
            audio_2.rect().bottom() + TRANSCRIPTION_GAP_ABOVE + late.body.margin_top
        );
        assert!(layouts[1].block("late").is_none());
        assert_eq!(coords(&layouts[0]), coords(&layouts[3]));
    }

    #[test]
    fn only_an_embedded_audio_attachment_shows_its_transcription() {
        let cases = [
            (BASE, true),
            (
                Page {
                    embed: false,
                    ..BASE
                },
                false,
            ),
            (
                Page {
                    mime_type: "application/pdf",
                    ..BASE
                },
                false,
            ),
            (
                Page {
                    mime_type: "audio/mpeg",
                    ..BASE
                },
                true,
            ),
        ];
        let pages: Vec<_> = cases.iter().map(|(page, _)| snapshot(*page)).collect();
        for ((page, shows), layout) in cases.iter().zip(layout_in_turn(&pages, &[])) {
            let label = (page.embed, page.mime_type);
            for id in ["transcript", "summary", "s-text"] {
                assert_eq!(layout.block(id).is_some(), *shows, "{id} {label:?}");
            }
            assert!(layout.block("after").is_some(), "{label:?}");
        }
    }
}
