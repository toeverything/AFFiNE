//! Reading position of the Page outline: the heading that the outline marks as active.

use blocksuite_playground_doc::{read::BlockContent, schema::ParagraphType};

use crate::{PlaygroundMode, PlaygroundView, block_flow::FlowKind};

/// Space between the top edge of the viewport and a heading that the outline reveals.
const REVEAL_TOP: f32 = 24.0;

/// Outline entry that a reveal scrolled to. It stays active while the page keeps the scroll
/// position that the reveal set.
pub(crate) struct OutlinePin {
    /// Revealed heading, or `None` for the document title.
    heading: Option<String>,
    /// Scroll position after the reveal, recorded on the first frame that applied it.
    scroll_y: Option<f32>,
}

fn is_heading_type(kind: ParagraphType) -> bool {
    matches!(
        kind,
        ParagraphType::H1
            | ParagraphType::H2
            | ParagraphType::H3
            | ParagraphType::H4
            | ParagraphType::H5
            | ParagraphType::H6
    )
}

fn is_heading(kind: &FlowKind) -> bool {
    matches!(kind, FlowKind::Paragraph(kind) if is_heading_type(*kind))
}

impl PlaygroundView {
    /// Move a Page outline heading and its children to the target heading's sibling list.
    pub fn move_outline_heading(
        &mut self,
        source: &str,
        target: &str,
        after: bool,
        cx: &mut ui::Context<Self>,
    ) {
        if source == target || self.page_readonly() || self.mode != PlaygroundMode::Page {
            return;
        }
        let Some(root) = self.page_snapshot().and_then(|page| page.root.as_ref()) else {
            return;
        };
        let heading_location = |id: &str| {
            root.children
                .iter()
                .filter(|node| node.is_page_visible_note())
                .flat_map(|note| note.walk())
                .find_map(|parent| {
                    parent
                        .children
                        .iter()
                        .enumerate()
                        .find_map(|(index, child)| {
                            (child.id == id
                                && matches!(child.content, BlockContent::Paragraph { kind, .. }
                                if is_heading_type(kind)))
                            .then_some((parent, index, child))
                        })
                })
        };
        let Some((old_parent, source_index, heading)) = heading_location(source) else {
            return;
        };
        let Some((parent, target_index, _)) = heading_location(target) else {
            return;
        };
        if heading.walk().any(|node| node.id == parent.id) {
            return;
        }
        let mut index = target_index + usize::from(after);
        if old_parent.id == parent.id {
            index -= usize::from(source_index < index);
            if index == source_index {
                return;
            }
        }
        let (old_parent, parent) = (old_parent.id.clone(), parent.id.clone());
        let now = self.now_ms(cx) as u64;
        let commit = self
            .page_mut()
            .and_then(|page| page.reparent_block(source, &old_parent, &parent, index as u64, now));
        match commit {
            Ok(Some(commit)) => {
                if let Some(id) = self.page_id.clone() {
                    self.send_page_update(&id, commit.update);
                }
                self.capture_reading_anchor();
                self.refresh_document();
                self.resolve_remote_selection(cx);
                cx.notify();
            }
            Ok(None) => {}
            Err(error) => eprintln!("outline move: {error}"),
        }
    }

    /// Scroll the page to an outline entry: the title (`None`) to the top, a heading to
    /// 24 px below the top edge. The entry stays active until the page scrolls again.
    pub fn reveal_outline_heading(&mut self, heading: Option<String>, cx: &mut ui::Context<Self>) {
        self.editor.reveal = false;
        self.page_scroll_fling = None;
        match &heading {
            Some(id) => self.reading_anchor = Some((id.clone(), REVEAL_TOP)),
            None => {
                self.reading_anchor = None;
                self.scroll_y = 0.0;
            }
        }
        self.outline_pin = Some(OutlinePin {
            heading,
            scroll_y: None,
        });
        cx.notify();
    }

    /// Heading at the reading position of the Page viewport, as BlockSuite's outline finds
    /// it: the last laid-out heading whose center lies above the viewport center plus its
    /// own height. `None` means the document title, above the first heading.
    pub fn active_outline_heading(&self) -> Option<&str> {
        if self.mode != PlaygroundMode::Page {
            return None;
        }
        let (_, layout) = self.layout.as_ref()?;
        if let Some(pin) = &self.outline_pin
            && pin.scroll_y.is_none_or(|y| y == self.scroll_y)
        {
            match pin.heading.as_deref() {
                None => return None,
                Some(id)
                    if layout
                        .block(id)
                        .is_some_and(|block| is_heading(&block.body.kind)) =>
                {
                    return Some(id);
                }
                Some(_) => {}
            }
        }
        let viewport_height = self.window_size.1 - self.topbar_height();
        let center = self.scroll_y + viewport_height / 2.0;
        let mut active = None;
        for block in &layout.blocks {
            // A later block whose top is a viewport height below the center is past it,
            // unless it is taller than two viewports.
            if block.y >= center + viewport_height {
                break;
            }
            let height = block.body.height;
            if is_heading(&block.body.kind) && block.y + height / 2.0 < center + height {
                active = Some(block.block_id.as_str());
            }
        }
        active
    }

    /// Record where a reveal landed, and release it once the page scrolls elsewhere.
    pub(crate) fn settle_outline_pin(&mut self) {
        let Some(pin) = &mut self.outline_pin else {
            return;
        };
        match pin.scroll_y {
            None => pin.scroll_y = Some(self.scroll_y),
            Some(y) if y != self.scroll_y => self.outline_pin = None,
            Some(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::BlockSpec;
    use y_octo::{Any, SessionValue};

    use super::ParagraphType;
    use crate::{
        HOME_PAGE_ID, PlaygroundOptions,
        room_client::DocState,
        tests::{Session, open},
    };

    /// Headings `h0..h4` after 40 intro paragraphs: `h0` to `h2` and `h3` are 40 paragraphs
    /// apart, `h4` follows `h3` directly.
    fn outline_doc() -> DocState {
        let mut state = DocState::new("outline", 44).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Guide", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        let mut now = 1;
        let mut add = |id: String, spec: BlockSpec, parent: Option<&str>| {
            now += 1;
            page.add_block(&id, spec, parent, None, now).unwrap();
        };
        add(
            "root".into(),
            BlockSpec::Page {
                title: "Guide".into(),
            },
            None,
        );
        add("note".into(), BlockSpec::Note { xywh: None }, Some("root"));
        for line in 0..40 {
            add(
                format!("intro-{line}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Intro line {line}."),
                },
                Some("note"),
            );
        }
        for section in 0..5 {
            add(
                format!("h{section}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H2,
                    text: format!("Section {section}"),
                },
                Some("note"),
            );
            if section == 3 {
                continue;
            }
            for line in 0..40 {
                add(
                    format!("p{section}-{line}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Line {line} of section {section}."),
                    },
                    Some("note"),
                );
            }
        }
        page.stop_capturing().unwrap();
        state
    }

    fn outline_session() -> Session {
        let session = open(1280, 800, PlaygroundOptions::default());
        session.view(|view, cx| view.set_document(outline_doc(), cx));
        session.frame();
        session
    }

    fn heading_box(session: &Session, id: &str) -> (f32, f32) {
        session.view(|view, _| {
            let layout = view.flow_layout().unwrap();
            let block = layout.block(id).unwrap();
            (block.y, block.body.height)
        })
    }

    fn scroll_to(session: &Session, y: f32) -> Option<String> {
        session.view(|view, _| view.scroll_y = y);
        session.frame();
        session.view(|view, _| view.active_outline_heading().map(str::to_owned))
    }

    #[test]
    fn active_outline_heading_switches_when_the_heading_center_crosses_the_viewport_center() {
        let session = outline_session();
        let viewport_height = session.view(|view, _| view.window_size.1 - view.topbar_height());
        assert_eq!(scroll_to(&session, 0.0), None);
        for id in ["h0", "h1", "h2"] {
            let (y, height) = heading_box(&session, id);
            // Active once `y + height / 2 < scroll + viewport / 2 + height`.
            let threshold = y - height / 2.0 - viewport_height / 2.0;
            let before = scroll_to(&session, (threshold - 1.0).floor());
            assert_ne!(before.as_deref(), Some(id), "{id} before its threshold");
            assert_eq!(
                scroll_to(&session, (threshold + 1.0).ceil()).as_deref(),
                Some(id),
                "{id} after its threshold"
            );
        }
    }

    #[test]
    fn outline_reveal_keeps_its_entry_active_until_the_page_scrolls() {
        let session = outline_session();
        let active = || session.view(|view, _| view.active_outline_heading().map(str::to_owned));

        // `h4` lies right below `h3`, so the geometry alone marks `h4` after the jump.
        session.view(|view, cx| view.reveal_outline_heading(Some("h3".into()), cx));
        session.frame();
        let (h3_y, _) = heading_box(&session, "h3");
        assert_eq!(session.view(|view, _| view.scroll_y), (h3_y - 24.0).round());
        assert_eq!(active().as_deref(), Some("h3"));
        session.frame();
        assert_eq!(
            active().as_deref(),
            Some("h3"),
            "an idle frame keeps the entry"
        );
        let scrolled = session.view(|view, _| view.scroll_y + 1.0);
        assert_eq!(scroll_to(&session, scrolled).as_deref(), Some("h4"));

        session.view(|view, cx| view.reveal_outline_heading(None, cx));
        session.frame();
        assert_eq!(session.view(|view, _| view.scroll_y), 0.0);
        assert_eq!(active(), None);

        // A revealed heading that has no layout any more gives way to the geometry.
        session.view(|view, cx| view.reveal_outline_heading(Some("h1".into()), cx));
        session.frame();
        assert_eq!(active().as_deref(), Some("h1"));
        session.view(|view, cx| {
            view.edit_document(cx, |doc| {
                let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                page.delete_block_subtree("note", "h1", 900).unwrap();
            });
        });
        session.frame();
        assert_eq!(active().as_deref(), Some("h0"));
    }

    #[test]
    fn outline_reveal_releases_a_heading_turned_into_text_in_place() {
        let session = outline_session();
        let active = || session.view(|view, _| view.active_outline_heading().map(str::to_owned));
        session.view(|view, cx| view.reveal_outline_heading(Some("h1".into()), cx));
        session.frame();
        assert_eq!(active().as_deref(), Some("h1"));
        let scroll_y = session.view(|view, _| view.scroll_y);

        session.view(|view, cx| {
            view.edit_document(cx, |doc| {
                let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                page.set_block_prop(
                    "h1",
                    "prop:type",
                    SessionValue::Any(Any::String("text".into())),
                    900,
                )
                .unwrap();
            });
        });
        session.frame();
        assert_eq!(session.view(|view, _| view.scroll_y), scroll_y);
        assert!(session.view(|view, _| view.flow_layout().unwrap().block("h1").is_some()));
        assert_eq!(active().as_deref(), Some("h0"));
    }
}
