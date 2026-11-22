use crate::i18n::Key;

use super::{
    BlockBody, BlockContent, BlockNode, BodyArgs, FlowBlock, FlowKind, FlowPass, FlowText,
    FlowTextLayout, InlineAlign, InlineBaseline, InlineStyle, Prim, Rc, TITLE_SPEC, layout_inline,
};

impl FlowPass<'_> {
    pub(super) fn push_title(&mut self, root: &BlockNode, top: f32, bottom: f32) {
        let title = match &root.content {
            BlockContent::Page { title } => title.plain.as_str(),
            _ => "",
        };
        let body = self.body("\u{0}title", &("title", title), |pass| {
            pass.title_body(title)
        });
        self.y = top + body.height + bottom;
        self.blocks.push(FlowBlock {
            block_id: root.id.clone(),
            is_title_block: true,
            x: 0.0,
            y: top,
            has_gutter_chevron: false,
            args: BodyArgs {
                width: self.input.width,
                list_depth: 0,
                align: self.input.start_align(),
            },
            body,
        });
    }

    fn title_body(&mut self, title: &str) -> BlockBody {
        let width = self.input.width;
        let (text, color) = if title.is_empty() {
            let placeholder = Key::EditorPageTitlePlaceholder.t(self.input.locale);
            (placeholder, self.palette.placeholder.opacity(0.5))
        } else {
            (title, self.palette.text_primary)
        };
        let style = InlineStyle::new(
            self.input.font_family(),
            TITLE_SPEC.font_size,
            TITLE_SPEC.font_weight,
            color,
        );
        let layout = Rc::new(layout_inline(
            text,
            &style,
            width,
            TITLE_SPEC.line_height,
            InlineBaseline::At(TITLE_SPEC.baseline),
            InlineAlign::Left,
            self.window,
        ));
        BlockBody {
            kind: FlowKind::Title,
            width,
            height: layout.height(),
            margin_top: TITLE_SPEC.margin_top,
            margin_bottom: TITLE_SPEC.margin_bottom,
            plain: text.to_string(),
            prims: vec![Prim::Text {
                x: 0.0,
                y: 0.0,
                layout: layout.clone(),
                clip: None,
            }],
            text: Some(FlowText {
                x: 0.0,
                y: 0.0,
                layout: FlowTextLayout::Plain(layout),
                plain_utf16_len: crate::inline_input::utf16_len(text),
            }),
            prefix: None,
            code_scroll: None,
            pdf_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        }
    }
}
