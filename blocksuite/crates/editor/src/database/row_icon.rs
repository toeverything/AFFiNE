//! The database's synthetic `type` property is read from each row block.

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode},
    schema::{ListType, ParagraphType},
};
use ui_tokens::icons::{self, IconDef};

pub(crate) fn row_type_icon(row: &BlockNode) -> &'static IconDef {
    match &row.content {
        BlockContent::Paragraph { kind, .. } => match kind {
            ParagraphType::Text => &icons::TEXT,
            ParagraphType::Quote => &icons::QUOTE,
            ParagraphType::H1 => &icons::HEADING_1,
            ParagraphType::H2 => &icons::HEADING_2,
            ParagraphType::H3 => &icons::HEADING_3,
            ParagraphType::H4 => &icons::HEADING_4,
            ParagraphType::H5 => &icons::HEADING_5,
            ParagraphType::H6 => &icons::HEADING_6,
        },
        BlockContent::List { kind, .. } => match kind {
            ListType::Numbered => &icons::NUMBERED_LIST,
            ListType::Todo => &icons::CHECKBOX_CHECKED_LINEAR,
            ListType::Bulleted | ListType::Toggle => &icons::BULLETED_LIST,
        },
        _ => &icons::TEXT,
    }
}
