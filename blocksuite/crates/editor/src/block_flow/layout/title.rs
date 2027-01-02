use crate::i18n::Key;

use super::{
    BlockBody, BlockContent, BlockNode, BodyArgs, FlowBlock, FlowKind, FlowPass, FlowText,
    FlowTextLayout, InlineAlign, InlineBaseline, InlineStyle, Prim, Rc, TextSpec, layout_inline,
};

impl FlowPass<'_> {
    pub(super) fn push_title(&mut self, root: &BlockNode, spec: TextSpec, top: f32, bottom: f32) {
        let title = match &root.content {
            BlockContent::Page { title } => title.plain.as_str(),
            _ => "",
        };
        let spec_key = (
            spec.font_size.to_bits(),
            spec.font_weight.to_bits(),
            spec.line_height.to_bits(),
            spec.baseline.to_bits(),
            spec.margin_top.to_bits(),
            spec.margin_bottom.to_bits(),
        );
        let body = self.body("\u{0}title", &("title", title, spec_key), |pass| {
            pass.title_body(title, spec)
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

    fn title_body(&mut self, title: &str, spec: TextSpec) -> BlockBody {
        let width = self.input.width;
        let (text, color) = if title.is_empty() {
            let placeholder = Key::EditorPageTitlePlaceholder.t(self.input.locale);
            (placeholder, self.palette.placeholder.opacity(0.5))
        } else {
            (title, self.palette.text_primary)
        };
        let style = InlineStyle::new(
            self.input.font_family(),
            spec.font_size,
            spec.font_weight,
            color,
        );
        let layout = Rc::new(layout_inline(
            text,
            &style,
            width,
            spec.line_height,
            InlineBaseline::At(spec.baseline),
            InlineAlign::Left,
            self.window,
        ));
        let flow_layout = FlowTextLayout::Plain(layout.clone());
        let plain = flow_layout.shared_plain(text);
        BlockBody {
            kind: FlowKind::Title,
            deleted_embed_card: false,
            width,
            height: layout.height(),
            margin_top: spec.margin_top,
            margin_bottom: spec.margin_bottom,
            plain,
            prims: vec![Prim::Text {
                x: 0.0,
                y: 0.0,
                layout,
                clip: None,
            }],
            text: Some(FlowText {
                x: 0.0,
                y: 0.0,
                layout: flow_layout,
                plain_utf16_len: crate::inline_input::utf16_len(text),
            }),
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        }
    }
}
